Pod::Spec.new do |s|
  s.name = 'ActriumSvg'
  s.version = '1.0.0'
  s.summary = 'Actrium static diagram view'
  s.homepage = 'https://github.com/Actrium/actrium'
  s.license = 'Apache-2.0'
  s.author = 'Actrium'
  s.source = { :git => 'https://github.com/Actrium/actrium.git', :tag => s.version.to_s }
  s.osx.deployment_target = '14.0'
  s.ios.deployment_target = '17.0'
  s.source_files = 'ActriumSvgView.mm', 'ActriumSvgText.h'
  s.private_header_files = 'ActriumSvgText.h'
  s.requires_arc = true
  s.frameworks = 'CoreText', 'QuartzCore'
  s.dependency 'React-Core'
  s.pod_target_xcconfig = {
    'HEADER_SEARCH_PATHS' => '$(inherited) "$(PODS_TARGET_SRCROOT)/../../../../crates/actrium-svg/include"'
  }
  s.user_target_xcconfig = {
    'FRAMEWORK_SEARCH_PATHS' => '$(inherited) "$(BUILT_PRODUCTS_DIR)/ActriumSvg"',
    'OTHER_LDFLAGS' => '$(inherited) -framework ActriumSvgCore'
  }
end
